local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Agents = h7:GetService("Agents")

local seen = h7.Root:Value("none")
local started = h7.Root:Value("none")
local ends = h7.Root:Value("")
-- The subagent SubagentStarted gave, and the one Get gave first: the
-- segment binds to their live State.
local held, got = nil, nil
local holding = h7.Root:Value(0)

Agents.SubagentStarted:Connect(function(session, agent)
	held = agent
	holding:Set(holding:Get() + 1)
	seen:Set(agent.Name .. " in " .. tostring(session.Id ~= nil))
end)

-- Each BackgroundEnded of a thread this plugin started, in order.
Agents.BackgroundEnded:Connect(function(_session, ending)
	local part = ending.Reason
	if ending.Reason == "turn_ended" then
		local t = ending.Turn
		part ..= " " .. table.concat({
			tostring(type(t.Id) == "string" and t.Id ~= ""),
			tostring(type(t.AtMs) == "number" and t.AtMs > 0),
			tostring(t.InputTokens),
			tostring(t.CacheReadTokens),
			tostring(t.CacheCreationTokens),
			tostring(t.LastText),
		}, " ")
	elseif ending.Text then
		part ..= " " .. ending.Text
	end
	ends:Set(ends:Get() .. "[" .. part .. "]")
end)

UI:Segment({
	Id = "agents",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				use(holding)
				local live = (if held then use(held.State) else "none") .. "/" .. (if got then use(got.State) else "none")
				return "subagent " .. use(seen) .. " | live " .. live .. " | started " .. use(started) .. " | ends " .. use(ends)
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
			local now = Agents:Get(inv.Session, first.Id)
			if not got then
				got = now
				holding:Set(holding:Get() + 1)
			end
			local watched = Agents:Watch(inv.Session, first.Id):Get()
			text ..= " " .. first.Name .. " " .. first.State:Get()
			text ..= " get " .. tostring(now ~= nil and now.Id == first.Id)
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
				started:Set("ok " .. tostring(session.Background and session.Background.By) .. " " .. session.Id)
			else
				started:Set("refused " .. err.code)
			end
		end)
	end,
})
