local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Storage = h7:GetService("Storage")

local notes = Storage:GetStore("notes")
local marks = Storage:GetStore("marks")
local private = Storage:GetStore("private")

-- /mark <text>: both thread stores of the invoking thread.
Input:Command({
	Name = "mark",
	Description = "Mark this thread in both thread stores",
	Run = function(inv)
		local ok, err = marks:For(inv.Session):Set("tag", inv.Args)
		private:For(inv.Session):Set("tag", inv.Args)
		UI:Toast(inv.Window, "marked " .. tostring(ok) .. " " .. (if err then err.code else "-"))
	end,
})

-- /note <text>: the global store.
Input:Command({
	Name = "note",
	Description = "Keep a note in the global store",
	Run = function(inv)
		local ok = notes:Set("last", inv.Args)
		UI:Toast(inv.Window, "noted " .. tostring(ok))
	end,
})

-- /show [chat id]: the marks of that chat, else of the invoking thread.
Input:Command({
	Name = "show",
	Description = "Show this thread's marks (or a chat id's) and the note",
	Run = function(inv)
		local target: any = if inv.Args ~= "" then inv.Args else inv.Session
		UI:Toast(
			inv.Window,
			"show "
				.. tostring(marks:For(target):Get("tag"))
				.. " "
				.. tostring(private:For(target):Get("tag"))
				.. " "
				.. tostring(notes:Get("last"))
		)
	end,
})
