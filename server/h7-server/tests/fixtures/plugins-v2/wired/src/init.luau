local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Theme = h7:GetService("Theme")
local Settings = h7:GetService("Settings")
local Chat = h7:GetService("Chat")
local Sessions = h7:GetService("Sessions")

local last = h7.Root:Value("none")
local picked = h7.Root:Value("nothing")
local greeting = Settings:String("greeting")

-- Sessions.All is live: a thread opened draws the segment again.
UI:Segment({
	Id = "state",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				local all = use(Sessions.All)
				return "threads " .. tostring(#all) .. " | " .. use(last) .. " | picked " .. use(picked)
			end),
		})
	end,
})

Input:Command({
	Name = "wired",
	Description = "Name this chat and say what the services gave",
	Run = function(inv)
		local session = inv.Session
		if session == nil then
			last:Set("no session")
			return
		end
		Chat:Rename(session, "named by wired")
		local chat = Chat:Of(session)
		local name = if chat then chat.Name else "no chat"
		last:Set(greeting:Get() .. " ms " .. tostring(Theme:Ms(120)) .. " " .. tostring(name))
	end,
})

local selected = h7.Root:Value(nil)
local picker = UI:Float({
	Id = "picker",
	Title = "Pick one",
	Render = function(_scope, _win, _props)
		return UI.List({
			Items = {
				{ Id = "a", Content = UI.Text({ Text = "Apple" }) },
				{ Id = "b", Content = "Banana" },
			},
			Selected = selected,
			OnActivate = function(id)
				picked:Set(id)
			end,
		})
	end,
})
picker.Closed:Connect(function(_win)
	last:Set("closed")
end)

Input:Command({
	Name = "pick",
	Description = "Pick a fruit in a float",
	Run = function(inv)
		picker:Open(inv.Window)
	end,
})
