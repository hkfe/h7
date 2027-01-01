--!strict
-- chats: /rename, /pin and /unpin on the thread the command ran in.
--
-- /rename with a name names the thread; alone, it shows a field on the
-- thread to type one.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Thread = h7:GetService("Thread")

local Name = require("./name")

-- What a command answers: its text and tone.
type Said = { Text: string, Tone: "normal" | "warn" }

local function failed(what: string, err: any): Said
	return { Text = what .. ": " .. (if err and err.message then err.message else "it failed"), Tone = "warn" }
end

-- Names the thread; waits for H7, so call it in a handler or a task.
local function rename(thread: string, text: string): Said
	local name = Name.clean(text)
	if name == "" then
		return { Text = "a chat's name cannot be empty", Tone = "warn" }
	end
	local _, err = Thread:At(thread):Rename(name):Await()
	if err then
		return failed("rename", err)
	end
	return { Text = "renamed to " .. name, Tone = "normal" }
end

-- /rename alone: a field on the thread, until enter.
local field: { [string]: boolean } = {}

local function closeField(thread: string)
	field[thread] = nil
	UI:Unmount("rename-" .. string.gsub(thread, "[^%w]", "-"))
end

local function openField(thread: string)
	field[thread] = true
	UI:Mount({
		Id = "rename-" .. string.gsub(thread, "[^%w]", "-"),
		Slot = "card",
		Target = thread,
		Title = "Rename this chat",
		Render = function(scope: any)
			local name = scope:Value("")
			return UI.Input({
				Label = "Name",
				Value = name,
				OnSubmit = function()
					closeField(thread)
					-- Not a command: the answer is a note, in the window
					-- that typed it.
					Tasks:Spawn(function()
						local said = rename(thread, name:Get())
						UI:Notify(said.Text, { Tone = said.Tone, Group = "chats" })
					end)
				end,
			})
		end,
	})
end

local NO_CHAT: Said = { Text = "open a chat first", Tone = "warn" }

-- Each command's return value is its reply, in the window that ran it.
Input:Command("rename", function(inv): Said?
	local thread = inv.Thread
	if not thread or thread == "" then
		return NO_CHAT
	end
	if Name.clean(inv.Args or "") ~= "" then
		return rename(thread, inv.Args)
	elseif field[thread] then
		closeField(thread)
	else
		openField(thread)
	end
	return nil
end)

local function pin(pinned: boolean)
	return function(inv): Said
		local thread = inv.Thread
		if not thread or thread == "" then
			return NO_CHAT
		end
		local _, err = Thread:At(thread):Pin(pinned):Await()
		if err then
			return failed(if pinned then "pin" else "unpin", err)
		end
		return { Text = if pinned then "pinned" else "unpinned", Tone = "normal" }
	end
end

Input:Command("pin", pin(true))
Input:Command("unpin", pin(false))
