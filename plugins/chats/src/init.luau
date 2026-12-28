--!strict
-- chats: /rename, /pin and /unpin on the thread the command ran in.
--
-- /rename with a name names the thread; alone, it shows a field on the
-- thread to type one.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
-- Typed as any: the generated types do not know Thread:At yet.
local Thread = h7:GetService("Thread") :: any

local Name = require("./name")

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

local function failed(what: string, err: any)
	toast(what .. ": " .. (if err and err.message then err.message else "it failed"), "warn")
end

local function rename(thread: string, text: string)
	local name = Name.clean(text)
	if name == "" then
		toast("a chat's name cannot be empty", "warn")
		return
	end
	Tasks:Spawn(function()
		local _, err = Thread:At(thread):Rename(name):Await()
		if err then
			failed("rename", err)
		else
			toast("renamed to " .. name)
		end
	end)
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
					rename(thread, name:Get())
				end,
			})
		end,
	})
end

local function threadOf(inv: any): string?
	if not inv.Thread or inv.Thread == "" then
		toast("open a chat first", "warn")
		return nil
	end
	return inv.Thread
end

Input:Command("rename", function(inv)
	local thread = threadOf(inv)
	if not thread then
		return
	end
	if Name.clean(inv.Args or "") ~= "" then
		rename(thread, inv.Args)
	elseif field[thread] then
		closeField(thread)
	else
		openField(thread)
	end
end)

local function pin(pinned: boolean)
	return function(inv)
		local thread = threadOf(inv)
		if not thread then
			return
		end
		Tasks:Spawn(function()
			local _, err = Thread:At(thread):Pin(pinned):Await()
			if err then
				failed(if pinned then "pin" else "unpin", err)
			else
				toast(if pinned then "pinned" else "unpinned")
			end
		end)
	end
end

Input:Command("pin", pin(true))
Input:Command("unpin", pin(false))
