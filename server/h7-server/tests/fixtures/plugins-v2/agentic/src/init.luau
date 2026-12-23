local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Agents = h7:GetService("Agents")

local seen = h7.Root:Value("none")
local started = h7.Root:Value("none")

Agents.SubagentStarted:Connect(function(session, agent)
	seen:Set(agent.Name .. " in " .. tostring(session.Id ~= nil))
end)

UI:Segment({
	Id = "agents",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "subagent " .. use(seen) .. " | started " .. use(started)
			end),
		})
	end,
})

Input:Command({
	Name = "subs",
	Run = function(inv)
		local list = Agents:For(inv.Session):Get()
		local text = "subs " .. tostring(#list)
		local first = list[1]
		if first then
			local got = Agents:Get(inv.Session, first.Id)
			local watched = Agents:Watch(inv.Session, first.Id):Get()
			text ..= " " .. first.Name .. " " .. first.State:Get()
			text ..= " get " .. tostring(got ~= nil and got.Id == first.Id)
			text ..= " watch " .. tostring(watched ~= nil and watched.N == 1)
		end
		UI:Toast(inv.Window, text)
	end,
})

Input:Command({
	Name = "start",
	Run = function(inv)
		local cwd = inv.Args
		Tasks:Spawn(function()
			local session, err = Agents:Start({ Cwd = cwd, Prompt = "hi", Name = "bg" }):Await()
			if session then
				started:Set("ok " .. tostring(session.Background and session.Background.By))
			else
				started:Set("refused " .. err.code)
			end
		end)
	end,
})
