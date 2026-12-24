local UI = h7:GetService("UI")
local Storage = h7:GetService("Storage")

-- Version 0 is the v1 data: the h7.store keys and the per-chat meta a 0.4
-- home kept for this plugin. Taken in as they were.
Storage:Migrate("notes", 0, function(old: any): any
	return old
end)
Storage:Migrate("marks", 0, function(old: any): any
	return old
end)

local notes = Storage:GetStore("notes")
local marks = Storage:GetStore("marks")

local tags = notes:Get("tags/c1")
local said = "kept "
	.. tostring(notes:Get("by"))
	.. " "
	.. tostring(tags and tags[1])
	.. " "
	.. tostring(marks:For("c1"):Get("tag"))

UI:Segment({
	Id = "kept",
	Bar = "status",
	Render = function(_scope, _win)
		return UI.Text({ Text = said })
	end,
})
