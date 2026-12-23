local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Plugins = h7:GetService("Plugins")

-- At load: provider is lazy, so it loads first.
local provider = Plugins:Get("provider")
local absent = Plugins:Get("absent")
local added = h7.Root:Value("none")

UI:Segment({
	Id = "uses",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "count " .. tostring(use(provider.Count)) .. " absent " .. tostring(absent) .. " added " .. use(added)
			end),
		})
	end,
})

Input:Command({
	Name = "bump",
	Run = function(_inv)
		Tasks:Spawn(function()
			local got, err = provider.Add(1):Await()
			added:Set(if got then tostring(got) else err.code)
		end)
	end,
})
